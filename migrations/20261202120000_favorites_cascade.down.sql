create table favorite_photos_old
(
    user_id  text    not null,
    photo_id integer not null,
    primary key (user_id, photo_id),
    foreign key (user_id) references users (id),
    foreign key (photo_id) references photos (id)
);

insert into favorite_photos_old (user_id, photo_id)
select user_id, photo_id from favorite_photos;

drop table favorite_photos;

alter table favorite_photos_old rename to favorite_photos;
